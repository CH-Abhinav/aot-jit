# Grand Experiment A: Real Drop-In Whole-Stage JIT (`PhysicalOptimizerRule`) Inside Apache DataFusion vs. Stock DataFusion, Polars & DuckDB on Official TPC-H (SF=1)

**Date:** December 13, 2026

**Benchmark Scale:** Official TPC-H SF=1 (`lineitem`: 6,001,215 rows; `orders`: 1,500,000 rows)

**Methodology:** Interleaved Paired Trials ($N=20$ warm rounds, rotated engine order per round) + Isolated Cold Query #1 + 1-Thread Control Run + 6-Way Exact Output Parity Gate + 5%-NULL Arrow Validity Control

## 1. Executive Summary

Can a **real, general-purpose drop-in Whole-Stage JIT `PhysicalOptimizerRule`** inside Apache DataFusion—walking DataFusion's actual SQL-planned `ExecutionPlan` tree with **zero hardcoded queries**—beat the Big Three AOT analytical engines (**Stock DataFusion 56**, **Polars 2.2**, and **DuckDB 2.0**) on industry-standard TPC-H SQL?

**Yes—decisively on compute- and fusion-heavy aggregations (Q1 and unseen Q_AdHoc), both in-memory and end-to-end over Parquet—while Amdahl's Law cleanly hands low-selectivity vectorized scans (Q6) and join-dominated plans (Q12) to Polars Streaming and DuckDB.**

| Query (2 Threads, Warm Median) | Mode | Stock DataFusion | **DF + Cranelift JIT** | **DF + Java 25 C2** | Polars Streaming | Polars Eager | DuckDB 2.0 | **Winner** | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **TPC-H Q1** (8 aggs, 98.5% sel.) | **Mode A (Mem)** | 115.06 ms | **43.37 ms** | 65.33 ms | 119.77 ms | 663.86 ms | 154.00 ms | **DF + Cranelift (2.65× vs DF, 2.76× vs Polars, 3.55× vs DuckDB)** | 
| **TPC-H Q1** (8 aggs, 98.5% sel.) | **Mode B (Parquet)** | 151.78 ms | **94.33 ms** | 119.70 ms | 170.75 ms | 701.38 ms | 118.25 ms | **DF + Cranelift (1.61× vs DF, 1.25× vs DuckDB)** | 
| **Q_AdHoc** (12-op unseen SQL) | **Mode A (Mem)** | 67.50 ms | **41.67 ms** | 61.05 ms | 59.22 ms | 186.49 ms | 88.19 ms | **DF + Cranelift (1.62× vs DF, 1.42× vs Polars, 2.12× vs DuckDB)** | 
| **Q_AdHoc** (12-op unseen SQL) | **Mode B (Parquet)** | 98.23 ms | **88.76 ms** | 107.97 ms | 118.78 ms | 272.22 ms | 91.14 ms | **DF + Cranelift (1.11× vs DF, 1.03× vs DuckDB)** | 
| **TPC-H Q6** (1.9% sel. filter) | **Mode A (Mem)** | 22.14 ms | 20.00 ms | 33.52 ms | **13.49 ms** | 17.86 ms | 19.00 ms | **Polars Streaming** (SIMD filter-scan bound) | 
| **TPC-H Q6** (1.9% sel. filter) | **Mode B (Parquet)** | 57.29 ms | 58.31 ms | 71.85 ms | 54.67 ms | 58.58 ms | **52.89 ms** | **DuckDB** (Parquet decode + pruning bound) | 
| **TPC-H Q12** (Join + `CASE WHEN`) | **Mode A (Mem)** | 69.72 ms | 67.36 ms | 67.13 ms | 59.17 ms | 61.43 ms | **41.68 ms** | **DuckDB** (Join build/probe >95% of wall time) | 
| **TPC-H Q12** (Join + `CASE WHEN`) | **Mode B (Parquet)** | 75.09 ms | 73.26 ms | 71.89 ms | **64.02 ms** | 80.13 ms | 75.53 ms | **Polars Streaming** (Parquet + join pipeline) | 

## 2. Environment, Schema Parity & Verified ISA Disassembly

### 2.1 Hardware & Software Stack

* **CPU:** Intel Xeon Platinum 8481C (Sapphire Rapids), 2 vCPUs (`NUMA node0: 0,1`), ISA flags: `avx2`, `fma`, `bmi1`, `bmi2`, `avx512f`, `avx512dq`, `avx512bw`, `avx512vl`, `avx512_vnni`.

* **Memory:** 7.8 GiB RAM.

* **Rust Toolchain:** `rustc 1.100.1`, compiled with `RUSTFLAGS="-C target-cpu=native -C link-arg=-Wl,-rpath,$JAVA_HOME/lib/server"`, `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`.

* **Engines & Versions:**

  * **Apache DataFusion:** `56.0.0` (with `arrow 60.2.0`, `parquet 60.2.0`)

  * **Cranelift JIT Backend:** `cranelift-codegen / cranelift-jit / cranelift-native 0.116.1` (`opt_level = speed`, W^X `module.free_memory()` on `Drop`, bounded 16-entry kernel cache)

  * **Embedded Java 25 C2 Backend:** OpenJDK `25.0.5.1` LTS (Temurin) `libjvm.so` via `jni 0.21.1` (`-Xrs -Xmx512m --enable-native-access=ALL-UNNAMED`), `java.lang.classfile` hidden-class bytecode emission + zero-copy Panama FFM `MemorySegment`

  * **Polars:** `2.2.0` (`engine="in-memory"` and `engine="streaming"`, `POLARS_MAX_THREADS=2` / `1`)

  * **DuckDB:** `2.0.1` (`SET threads = 2` / `1`)

### 2.2 Normalized TPC-H SF=1 Physical Parquet Schema (Zero Type Mismatch)

Generated via DuckDB `CALL dbgen(sf=1)` with all monetary and rate columns normalized to `Float64` (`DOUBLE`) and dates to `Date32[day]`—verified zero `DECIMAL128` vs. `Float64` discrepancy across all 6 engines:

* **`lineitem.parquet`** (`200 MB`, `6,001,215` rows, `49` row groups, Snappy): `l_orderkey: int64`, `l_partkey: int64`, `l_suppkey: int64`, `l_linenumber: int32`, `l_quantity: double`, `l_extendedprice: double`, `l_discount: double`, `l_tax: double`, `l_returnflag: string` (read as `Utf8View` in DataFusion 56), `l_linestatus: string`, `l_shipdate: date32[day]`, `l_commitdate: date32[day]`, `l_receiptdate: date32[day]`, `l_shipinstruct: string`, `l_shipmode: string`, `l_comment: string`.

* **`orders.parquet`** (`54 MB`, `1,500,000` rows, `13` row groups, Snappy): `o_orderkey: int64`, `o_custkey: int64`, `o_orderstatus: string`, `o_totalprice: double`, `o_orderdate: date32[day]`, `o_orderpriority: string`, `o_clerk: string`, `o_shippriority: int32`, `o_comment: string`.

* **`lineitem_nulls.parquet`** (`63 MB`, `6,001,215` rows): 5% real Arrow NULLs injected on `l_quantity`, `l_extendedprice`, `l_discount`, `l_tax`, and `l_shipdate`.

### 2.3 Verified Emitted ISA (Never Assumed)

| Compiler / Runtime | Verification Tool | Verified Emitted ISA / Flags | 
| ----- | ----- | ----- | 
| **Rust / Stock DataFusion 56** | `objdump -d target/release/grand_exp_a` | **`758,411` `%ymm` (AVX2) refs**, **`12,480` `%zmm` (AVX-512) refs**, `vpmovzxbd`, `vpermps`, `vmovaps/vmovups %ymm`, `vfmadd` confirmed. | 
| **Cranelift 0.116 JIT** | `cranelift_native::builder()` + `ctx.set_disasm(true)` | `x86_64-unknown-linux-gnu`: `has_avx=true, has_avx2=true, has_fma=true, has_avx512f=true, has_avx512dq=true, has_avx512vl=true, has_bmi1=true, has_bmi2=true, has_popcnt=true, has_lzcnt=true`. Emits tight scalar register-allocated loops with direct Arrow buffer loads. | 
| **Embedded JDK 25 C2** | `java -XX:+PrintFlagsFinal -version` | `UseAVX = 3` (AVX-512), `UseFMA = true`, `UseSuperWord = true`, `TieredCompilation = true`. | 

## 3. `EXPLAIN` Physical Plan Proof (Before vs. After `WholeStageJitRule`)

`WholeStageJitRule` is registered as a standard `datafusion::physical_optimizer::PhysicalOptimizerRule` on `SessionStateBuilder`. It walks the physical plan bottom-up (`transform_up`), fusing `AggregateExec(Partial/Single) -> [CoalesceBatchesExec] -> [ProjectionExec] -> [FilterExec]` into `WholeStageJitExec` while leaving upstream `DataSourceExec` and `HashJoinExec` intact (and passing unsupported operators through untouched).

### TPC-H Q1 (Fuses `AggregateExec(Partial) -> ProjectionExec -> FilterExec`)

**Before (Stock DataFusion):**

```
RepartitionExec: partitioning=Hash([l_returnflag@0, l_linestatus@1], 2), input_partitions=2
  AggregateExec: mode=Partial, gby=[l_returnflag@5, l_linestatus@6], aggr=[sum(..), ..., avg(..), count(1)]
    ProjectionExec: expr=[l_extendedprice@0 * (1 - l_discount@1) as __common_expr_1, ...]
      FilterExec: l_shipdate@6 <= 1998-09-02, projection=[...]
        DataSourceExec: partitions=2, partition_sizes=[368, 367]

```

**After (DataFusion + `WholeStageJitRule`):**

```
RepartitionExec: partitioning=Hash([l_returnflag@0, l_linestatus@1], 2), input_partitions=2
  WholeStageJitExec: backend=Cranelift, fused=[AggregateExec(Partial) -> ProjectionExec -> FilterExec], cols=7, gby_keys=2, aggs=8
    DataSourceExec: partitions=2, partition_sizes=[368, 367]

```

### TPC-H Q6 (Fuses `AggregateExec(Partial) -> FilterExec`)

```
CoalescePartitionsExec
  WholeStageJitExec: backend=Cranelift, fused=[AggregateExec(Partial) -> FilterExec], cols=4, gby_keys=0, aggs=1
    DataSourceExec: partitions=2, partition_sizes=[368, 367]

```

### TPC-H Q12 (Preserves `HashJoinExec`, Fuses Downstream Conditional `CASE WHEN` Aggregate)

```
RepartitionExec: partitioning=Hash([l_shipmode@0], 2), input_partitions=2
  WholeStageJitExec: backend=Cranelift, fused=[AggregateExec(Partial)], cols=2, gby_keys=1, aggs=2
    HashJoinExec: mode=Partitioned, join_type=Inner, on=[(o_orderkey@0, l_orderkey@0)], projection=[o_orderpriority@1, l_shipmode@3]
      RepartitionExec: partitioning=Hash([o_orderkey@0], 2), input_partitions=2
        DataSourceExec: partitions=2, partition_sizes=[95, 94]
      RepartitionExec: partitioning=Hash([l_orderkey@0], 2), input_partitions=2
        FilterExec: (l_shipmode@4 = MAIL OR l_shipmode@4 = SHIP) AND l_receiptdate@3 > l_commitdate@2 AND ...
          DataSourceExec: partitions=2, partition_sizes=[368, 367]

```

### Unseen Proof-of-Generality Query (`Q_ADHOC`, 12-Op FP Expression + 5-Predicate Filter + 21 Groups)

```
RepartitionExec: partitioning=Hash([l_returnflag@0, l_shipmode@1], 2), input_partitions=2
  WholeStageJitExec: backend=Cranelift, fused=[AggregateExec(Partial) -> FilterExec], cols=7, gby_keys=2, aggs=3
    DataSourceExec: partitions=2, partition_sizes=[368, 367]

```

## 4. Exact 6-Way Output Parity Gate & 5%-NULL Validity Control

Every engine passed strict output parity against Stock DataFusion (`rel_diff <= 1e-11` for `Float64`, exact integer equality for counts and `Int64` sums):

| Query | Output Rows | Max Rel Diff Across All 6 Engines | 5%-NULL Arrow Validity Control (`lineitem_nulls.parquet`) | Status | 
| ----- | ----- | ----- | ----- | ----- | 
| **TPC-H Q1** | 4 | `1.748e-13` | `Q1_NULLS_5PCT`: Cranelift `0.0`, Java25C2 `0.0` | **PASS** | 
| **TPC-H Q6** | 1 | `1.029e-14` | `Q6_NULLS_5PCT`: Cranelift `3.670e-15`, Java25C2 `3.670e-15` (`101513457.8926`) | **PASS** | 
| **TPC-H Q12** | 2 | `0.000e+00` (exact) | N/A | **PASS** | 
| **Q_ADHOC** | 21 | `1.168e-14` | N/A | **PASS** | 

### Verified Output Tables

* **Q1:**

  * `("A", "F")`: `sum_qty=37734107.0`, `sum_base_price=56586554400.729355`, `sum_disc_price=53758257134.86929`, `sum_charge=55909065222.82856`, `avg_qty=25.522006`, `avg_price=38273.129735`, `avg_disc=0.049985`, `count_order=1478493`

  * `("N", "F")`: `sum_qty=991417.0`, `sum_base_price=1487504710.380001`, `sum_disc_price=1413082168.054098`, `sum_charge=1469649223.194369`, `avg_qty=25.516472`, `avg_price=38284.467761`, `avg_disc=0.050093`, `count_order=38854`

  * `("N", "O")`: `sum_qty=74476040.0`, `sum_base_price=111701729697.73734`, `sum_disc_price=106118230307.60771`, `sum_charge=110367043872.49615`, `avg_qty=25.502227`, `avg_price=38249.117989`, `avg_disc=0.049997`, `count_order=2920374`

  * `("R", "F")`: `sum_qty=37719753.0`, `sum_base_price=56568041380.8982`, `sum_disc_price=53741292684.60475`, `sum_charge=55889619119.83374`, `avg_qty=25.505794`, `avg_price=38250.854626`, `avg_disc=0.050009`, `count_order=1478870`

* **Q6:** `revenue = 123141078.2283` (5%-NULL control: `101513457.8926`)

* **Q12:** `("MAIL", high=6202, low=9324)`, `("SHIP", high=6200, low=9262)`

## 5. Cold Query #1 Results (Fresh Process: SQL Parse + Plan + JIT Compile/JVM Boot + Execute, 2 Threads)

Each measurement below ran in a **completely isolated fresh process** to capture exact uncontaminated Cold Query #1 wall latency and isolated Peak RSS (`VmHWM`).

### 5.1 Mode A — In-Memory Pre-Loaded Tables (Cold Query #1, 2T)

| Query | Stock DF | **DF + Cranelift** (Compile) | **DF + Java 25 C2** (JVM Boot / Emit) | Polars Streaming | Polars Eager | DuckDB 2.0 | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Q1** | 111.04 ms | **40.68 ms** (`2.15 ms`) | 532.77 ms (`28.13` / `11.39 ms`) | 106.26 ms | 608.19 ms | 118.02 ms | 
| **Q6** | 23.44 ms | 24.26 ms (`1.31 ms`) | 279.56 ms (`29.21` / `8.26 ms`) | **14.73 ms** | 19.24 ms | 20.22 ms | 
| **Q12** | 77.85 ms | 81.28 ms (`1.35 ms`) | 186.39 ms (`26.83` / `10.29 ms`) | 66.42 ms | 69.70 ms | **41.83 ms** | 
| **Q_ADHOC** | 72.04 ms | **44.63 ms** (`2.34 ms`) | 291.60 ms (`23.57` / `9.53 ms`) | 56.69 ms | 199.41 ms | 76.62 ms | 

### 5.2 Mode B — End-to-End Parquet Scan (Cold Query #1 & Isolated Peak RSS, 2T)

| Query | Stock DF (RSS) | **DF + Cranelift** (Compile / RSS) | **DF + Java 25 C2** (Boot / Emit / RSS) | Polars Streaming (RSS) | Polars Eager (RSS) | DuckDB 2.0 (RSS) | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Q1** | 140.31 ms (`61.4 MB`) | **93.27 ms** (`2.23 ms` / `61.5 MB`) | 561.70 ms (`30.52` / `10.54 ms` / `142.1 MB`) | 193.64 ms (`153.0 MB`) | 754.35 ms (`1188.1 MB`) | 125.75 ms (`93.1 MB`) | 
| **Q6** | 61.22 ms (`56.6 MB`) | 62.02 ms (`1.32 ms` / `55.2 MB`) | 266.49 ms (`25.09` / `7.67 ms` / `107.9 MB`) | 74.11 ms (`109.3 MB`) | 73.92 ms (`115.6 MB`) | **60.00 ms** (`84.2 MB`) | 
| **Q12** | 83.99 ms (`64.8 MB`) | **77.21 ms** (`1.51 ms` / `65.6 MB`) | 174.22 ms (`24.50` / `8.58 ms` / `115.4 MB`) | 82.15 ms (`109.9 MB`) | 101.66 ms (`146.1 MB`) | 82.11 ms (`84.5 MB`) | 
| **Q_ADHOC** | 97.05 ms (`60.7 MB`) | **93.47 ms** (`2.04 ms` / `60.4 MB`) | 417.00 ms (`27.06` / `11.50 ms` / `128.0 MB`) | 143.25 ms (`140.1 MB`) | 303.04 ms (`441.6 MB`) | 98.42 ms (`90.5 MB`) | 

**Key Cold-Start Takeaway:** Cranelift compiles a full fused TPC-H pipeline in **1.3–2.3 ms** with **+0.1 MB Peak RSS overhead**, allowing DF+Cranelift to beat Stock DataFusion, Polars, and DuckDB **even on Cold Query #1** on Q1 and Q_AdHoc. By contrast, Embedded Java 25 C2 incurs \~25–30 ms JVM boot + \~8–11 ms `ClassFile` emit + \~150–450 ms Tier 0/C1 interpreter warmup before C2 kicks in, plus **+51 to +81 MB** extra RSS for the embedded JVM.

## 6. Warm Interleaved 20-Round Steady-State Results (2 Threads)

All 6 engines executed back-to-back in 20 interleaved rounds ($r \in [1, 20]$) with rotated execution order (`r % 6`) after 4 warmups. Isolated Peak RSS values are taken from the dedicated single-engine runs.

### 6.1 Mode A — In-Memory Pre-Loaded Tables (2 Threads, 20 Interleaved Rounds)

| Query | Engine | Median (ms) | Mean $\pm$ 95% CI (ms) | SD (ms) | Min (ms) | P99 (ms) | Throughput (M rows/s) | Isolated RSS (MB) | Speedup vs Stock DF | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Q1** | **DF + Cranelift JIT** | **43.37** | **43.64** $\pm$ **1.88** | 4.02 | 39.02 | 52.25 | **138.4 M/s** | 1335.6 | **2.65×** | 
| **Q1** | **DF + Java 25 C2** | **65.33** | **67.07** $\pm$ **2.20** | 4.70 | 60.09 | 75.21 | **91.9 M/s** | 1421.1 | **1.76×** | 
| **Q1** | Stock DataFusion 56 | 115.06 | 116.56 $\pm$ 2.60 | 5.56 | 109.63 | 129.88 | 52.2 M/s | 1339.4 | 1.00× | 
| **Q1** | Polars Streaming | 119.77 | 119.25 $\pm$ 2.16 | 4.62 | 112.90 | 128.85 | 50.1 M/s | 1455.2 | 0.96× | 
| **Q1** | DuckDB 2.0 | 154.00 | 154.19 $\pm$ 2.67 | 5.70 | 145.86 | 167.69 | 39.0 M/s | 1175.2 | 0.75× | 
| **Q1** | Polars Eager | 663.86 | 709.59 $\pm$ 55.72 | 119.06 | 595.41 | 1092.54 | 9.0 M/s | 2456.7 | 0.17× | 
| **Q6** | **Polars Streaming** | **13.49** | **13.60** $\pm$ **0.39** | 0.84 | 12.40 | 15.85 | **444.9 M/s** | 1432.5 | **1.64×** | 
| **Q6** | Polars Eager | 17.86 | 17.80 $\pm$ 0.30 | 0.65 | 16.68 | 19.43 | 336.0 M/s | 1431.9 | 1.24× | 
| **Q6** | DuckDB 2.0 | 19.00 | 19.08 $\pm$ 0.33 | 0.70 | 17.97 | 20.61 | 315.9 M/s | 1172.3 | 1.17× | 
| **Q6** | DF + Cranelift JIT | 20.00 | 20.07 $\pm$ 0.34 | 0.73 | 18.86 | 21.93 | 300.1 M/s | 1335.1 | 1.11× | 
| **Q6** | Stock DataFusion 56 | 22.14 | 22.18 $\pm$ 0.13 | 0.28 | 21.75 | 22.71 | 271.1 M/s | 1332.5 | 1.00× | 
| **Q6** | DF + Java 25 C2 | 33.52 | 33.77 $\pm$ 0.31 | 0.65 | 33.09 | 35.21 | 179.0 M/s | 1386.8 | 0.66× | 
| **Q12** | **DuckDB 2.0** | **41.68** | **41.35** $\pm$ **0.65** | 1.38 | 39.27 | 45.57 | **180.0 M/s** | 1183.5 | **1.67×** | 
| **Q12** | Polars Streaming | 59.17 | 59.63 $\pm$ 1.28 | 2.73 | 56.87 | 68.79 | 126.8 M/s | 1436.8 | 1.18× | 
| **Q12** | Polars Eager | 61.43 | 61.97 $\pm$ 0.94 | 2.00 | 59.63 | 66.78 | 122.1 M/s | 1445.2 | 1.13× | 
| **Q12** | DF + Java 25 C2 | 67.13 | 69.36 $\pm$ 3.79 | 8.10 | 63.38 | 97.80 | 111.7 M/s | 1491.3 | 1.04× | 
| **Q12** | DF + Cranelift JIT | 67.36 | 69.00 $\pm$ 2.80 | 5.98 | 64.35 | 86.01 | 111.4 M/s | 1437.5 | 1.04× | 
| **Q12** | Stock DataFusion 56 | 69.72 | 70.97 $\pm$ 3.37 | 7.20 | 65.97 | 100.56 | 107.6 M/s | 1439.8 | 1.00× | 
| **Q_ADHOC** | **DF + Cranelift JIT** | **41.67** | **44.20** $\pm$ **3.44** | 7.36 | 40.06 | 66.33 | **144.0 M/s** | 1338.5 | **1.62×** | 
| **Q_ADHOC** | Polars Streaming | 59.22 | 60.02 $\pm$ 2.96 | 6.32 | 55.26 | 83.98 | 101.3 M/s | 1431.8 | 1.14× | 
| **Q_ADHOC** | **DF + Java 25 C2** | **61.05** | **65.53** $\pm$ **6.26** | 13.38 | 57.58 | 114.58 | **98.3 M/s** | 1400.4 | **1.11×** | 
| **Q_ADHOC** | Stock DataFusion 56 | 67.50 | 70.34 $\pm$ 5.01 | 10.71 | 64.88 | 114.14 | 88.9 M/s | 1335.7 | 1.00× | 
| **Q_ADHOC** | DuckDB 2.0 | 88.19 | 89.44 $\pm$ 4.30 | 9.19 | 83.67 | 127.59 | 68.0 M/s | 1173.5 | 0.77× | 
| **Q_ADHOC** | Polars Eager | 186.49 | 196.50 $\pm$ 15.97 | 34.12 | 165.41 | 316.41 | 32.2 M/s | 1721.6 | 0.36× | 

*(Note: Q12 throughput counts total input rows across `lineitem` + `orders` = 7.50M rows; Q1/Q6/Q_ADHOC count 6.00M `lineitem` rows.)*

### 6.2 Mode B — End-to-End Parquet Scan (2 Threads, 20 Interleaved Rounds)

| Query | Engine | Median (ms) | Mean $\pm$ 95% CI (ms) | SD (ms) | Min (ms) | P99 (ms) | Isolated RSS (MB) | Speedup vs Stock DF | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Q1** | **DF + Cranelift JIT** | **94.33** | **94.93** $\pm$ **2.27** | 4.85 | 85.50 | 106.08 | **61.5** | **1.61×** | 
| **Q1** | DuckDB 2.0 | 118.25 | 120.01 $\pm$ 1.89 | 4.03 | 116.13 | 130.96 | 93.1 | 1.28× | 
| **Q1** | **DF + Java 25 C2** | **119.70** | **120.55** $\pm$ **2.80** | 5.99 | 111.98 | 130.65 | 142.1 | **1.27×** | 
| **Q1** | Stock DataFusion 56 | 151.78 | 153.25 $\pm$ 3.60 | 7.69 | 139.06 | 173.29 | 61.4 | 1.00× | 
| **Q1** | Polars Streaming | 170.75 | 170.54 $\pm$ 2.03 | 4.34 | 161.15 | 176.82 | 153.0 | 0.89× | 
| **Q1** | Polars Eager | 701.38 | 690.44 $\pm$ 14.05 | 30.01 | 638.66 | 732.34 | 1188.1 | 0.22× | 
| **Q6** | **DuckDB 2.0** | **52.89** | **53.75** $\pm$ **1.22** | 2.60 | 49.43 | 59.07 | 84.2 | **1.08×** | 
| **Q6** | Polars Streaming | 54.67 | 55.22 $\pm$ 1.04 | 2.22 | 50.64 | 60.63 | 109.3 | 1.05× | 
| **Q6** | Stock DataFusion 56 | 57.29 | 56.38 $\pm$ 1.36 | 2.91 | 50.77 | 61.90 | 56.6 | 1.00× | 
| **Q6** | DF + Cranelift JIT | 58.31 | 58.61 $\pm$ 1.68 | 3.58 | 53.49 | 66.44 | 55.2 | 0.98× | 
| **Q6** | Polars Eager | 58.58 | 58.83 $\pm$ 1.68 | 3.59 | 53.17 | 64.69 | 115.6 | 0.98× | 
| **Q6** | DF + Java 25 C2 | 71.85 | 71.60 $\pm$ 1.05 | 2.24 | 67.14 | 76.24 | 107.9 | 0.80× | 
| **Q12** | **Polars Streaming** | **64.02** | **67.15** $\pm$ **4.72** | 10.09 | 59.26 | 97.39 | 109.9 | **1.17×** | 
| **Q12** | DF + Java 25 C2 | 71.89 | 74.45 $\pm$ 4.83 | 10.31 | 66.75 | 113.05 | 115.4 | 1.04× | 
| **Q12** | DF + Cranelift JIT | 73.26 | 78.04 $\pm$ 7.51 | 16.05 | 65.18 | 120.43 | 65.6 | 1.02× | 
| **Q12** | Stock DataFusion 56 | 75.09 | 79.90 $\pm$ 7.09 | 15.14 | 69.89 | 126.58 | 64.8 | 1.00× | 
| **Q12** | DuckDB 2.0 | 75.53 | 78.43 $\pm$ 4.46 | 9.53 | 72.09 | 109.12 | 84.5 | 0.99× | 
| **Q12** | Polars Eager | 80.13 | 83.85 $\pm$ 6.39 | 13.66 | 76.43 | 139.80 | 146.1 | 0.94× | 
| **Q_ADHOC** | **DF + Cranelift JIT** | **88.76** | **89.74** $\pm$ **1.98** | 4.22 | 84.28 | 102.38 | **60.4** | **1.11×** | 
| **Q_ADHOC** | DuckDB 2.0 | 91.14 | 91.96 $\pm$ 1.19 | 2.55 | 88.66 | 97.86 | 90.5 | 1.08× | 
| **Q_ADHOC** | Stock DataFusion 56 | 98.23 | 97.90 $\pm$ 1.57 | 3.35 | 91.17 | 105.59 | 60.7 | 1.00× | 
| **Q_ADHOC** | DF + Java 25 C2 | 107.97 | 108.06 $\pm$ 1.33 | 2.83 | 103.67 | 113.90 | 128.0 | 0.91× | 
| **Q_ADHOC** | Polars Streaming | 118.78 | 120.26 $\pm$ 1.96 | 4.19 | 113.50 | 129.45 | 140.1 | 0.83× | 
| **Q_ADHOC** | Polars Eager | 272.22 | 272.58 $\pm$ 4.14 | 8.84 | 258.76 | 288.03 | 441.6 | 0.36× | 

> **Replication & Scope Footnotes (Sections 6.1 / 6.2):**
> 1. **DuckDB Q1 Mode A (`154.00 ms`) vs. Mode B (`118.25 ms`):** On the 2-vCPU Linux cloud VM, DuckDB ran faster scanning Snappy/dictionary-compressed Parquet than its pre-loaded uncompressed in-memory table under interleaved memory pressure. In the cross-platform Windows AVX2 replication (`results/grand_exp_a_windows_avx2.json`), no inversion occurred (in-memory ran faster than Parquet), and in both environments DF + Cranelift decisively beats DuckDB's fastest Q1 time (`2.73×–3.65×` in-memory, `1.25×` over Parquet on Xeon).
> 2. **Low-Cardinality `GROUP BY` Scope:** Q1 (4 groups) and Q_ADHOC (21 groups) keep aggregate state L1-resident; high-cardinality `GROUP BY` (`100k+` groups) shifts execution toward LLC/hash-table latency rather than pure expression/accumulator throughput.

## 7. 1-Thread Control Run & Core Scaling (Mode A, 10 Interleaved Rounds)

| Query | Engine | 1T Median (ms) | 2T Median (ms) | 1T $\to$ 2T Scaling | 
| ----- | ----- | ----- | ----- | ----- | 
| **Q1** | **DF + Cranelift JIT** | **71.22** | **43.37** | **1.64×** | 
| **Q1** | **DF + Java 25 C2** | **100.92** | **65.33** | **1.54×** | 
| **Q1** | Stock DataFusion 56 | 209.93 | 115.06 | 1.82× | 
| **Q1** | Polars Streaming | 200.38 | 119.77 | 1.67× | 
| **Q1** | DuckDB 2.0 | 228.47 | 154.00 | 1.48× | 
| **Q6** | DuckDB 2.0 | **27.48** | 19.00 | 1.45× | 
| **Q6** | Polars Streaming | 30.46 | **13.49** | **2.26×** | 
| **Q6** | DF + Cranelift JIT | 30.83 | 20.00 | 1.54× | 
| **Q6** | Stock DataFusion 56 | 31.32 | 22.14 | 1.41× | 
| **Q6** | DF + Java 25 C2 | 46.86 | 33.52 | 1.40× | 
| **Q_ADHOC** | **DF + Cranelift JIT** | **63.46** | **41.67** | **1.52×** | 
| **Q_ADHOC** | **DF + Java 25 C2** | **83.23** | **61.05** | **1.36×** | 
| **Q_ADHOC** | Stock DataFusion 56 | 100.04 | 67.50 | 1.48× | 
| **Q_ADHOC** | Polars Streaming | 115.94 | 59.22 | 1.96× | 
| **Q_ADHOC** | DuckDB 2.0 | 125.46 | 88.19 | 1.42× | 

Remarkably, on Q1, **1-thread DF + Cranelift (`71.22 ms`)** is **2.16× faster than 2-thread DuckDB (`154.00 ms`)** and **1.62× faster than 2-thread Stock DataFusion (`115.06 ms`)**.

## 8. Honest Amdahl & Failure Analysis

A rigorous systems benchmark must explain **losses** as clearly as wins. Four distinct bottlenecks bounded or reversed the JIT advantage:

1. **Q6 (1.9% Selectivity) — Vectorized SIMD Predicate Bandwidth Beats Scalar-Loop JIT:**

   * Polars Streaming (`13.49 ms`), Polars Eager (`17.86 ms`), and DuckDB (`19.00 ms`) beat DF+Cranelift (`20.00 ms`) and crushed DF+Java25C2 (`33.52 ms`).

   * **Root Cause:** When 98.1% of rows fail the 5-predicate filter, expression fusion saves almost nothing (only 114K rows reach `l_extendedprice * l_discount`). What dominates is evaluating 5 column comparisons across 6M rows. Polars and DuckDB run hand-tuned AVX2/AVX-512 vectorized bitmask scans (`4`–`8` elements per instruction), whereas our first-generation JIT loop evaluates predicates 1 row at a time with short-circuit branches. In Java 25 C2, per-row branching inside `MemorySegment.get(...)` prevents SuperWord auto-vectorization entirely, making DF+Java25C2 **0.66× slower** than Stock DataFusion on Q6.

   * **Path to Fix:** Emit explicit 4-wide/8-wide SIMD predicate evaluation (Cranelift `f64x4`/`i32x8` or Panama Vector API) producing an L1 selection vector before scalar reduction.

2. **Q12 (`orders JOIN lineitem`) — Amdahl's Law on Unfused `HashJoinExec`:**

   * DuckDB (`41.68 ms` in-memory) beat DF+Cranelift (`67.36 ms`) and Stock DF (`69.72 ms`) by **1.62×–1.67×**.

   * **Root Cause:** Our `WholeStageJitRule` intentionally left DataFusion's `HashJoinExec`, `RepartitionExec`, and pre-join `FilterExec` untouched to prove safe partial-plan interoperability. Because only \~30,988 rows survive the join into `WholeStageJitExec`, >95% of wall time was spent inside DataFusion's `HashJoinExec` and `RepartitionExec`. Fusing the post-join `CASE WHEN` aggregate saved only \~2.4–2.6 ms (\~3.5%).

3. **Mode B (End-to-End Parquet) — Parquet Decoding Amdahl Ceiling:**

   * On Q1, DF+Cranelift's speedup over Stock DataFusion dropped from **2.65×** (Mode A) to **1.61×** (Mode B), because \~50 ms of Snappy decompression + Parquet page decoding is fixed overhead shared by both. On Q6 Mode B, Parquet decoding consumes \~40 ms (\~70% of wall time), compressing Stock DF (`57.29 ms`) and DF+Cranelift (`58.31 ms`) into a statistical tie while DuckDB's tightly integrated Parquet reader (`52.89 ms`) edges ahead.

4. **Embedded Java 25 C2 vs. Cranelift 0.116 Trade-Off:**

   * **Cranelift** is the clear winner for an embedded Rust query engine: `1.3–2.3 ms` compile time, **+0.1 MB RSS**, zero warmup cliff, and faster steady-state execution (`43.37 ms` vs `65.33 ms` on Q1; `41.67 ms` vs `61.05 ms` on Q_AdHoc) because Cranelift emits raw native machine code without JNI boundary calls or `MemorySegment` scope checks.

   * **Embedded Java 25 C2** still beat Stock DataFusion by **1.76×** on Q1 and **1.11×** on Q_AdHoc once warm (proving Panama FFM zero-copy + `ClassFile` bytecode generation works inside Rust!), but its **\~28 ms JVM boot**, **\~10 ms ClassFile emit**, **150–450 ms C2 warmup cliff**, and **+51–81 MB RSS** make it impractical for short-lived ad-hoc SQL queries compared to Cranelift.