import datetime
import json
import os
import sys
import tempfile
import time

TPCH_DIR = os.environ.get("TPCH_DATA_DIR") or os.path.join(tempfile.gettempdir(), "tpch_sf1")
LINEITEM_PARQUET = os.path.join(TPCH_DIR, "lineitem.parquet")
ORDERS_PARQUET = os.path.join(TPCH_DIR, "orders.parquet")

def read_vm_hwm_mb():
    if os.name == "nt":
        try:
            import ctypes
            import ctypes.wintypes as wt

            class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
                _fields_ = [
                    ("cb", wt.DWORD),
                    ("PageFaultCount", wt.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            k32 = ctypes.windll.kernel32
            k32.GetCurrentProcess.restype = wt.HANDLE
            k32.K32GetProcessMemoryInfo.argtypes = [
                wt.HANDLE,
                ctypes.POINTER(PROCESS_MEMORY_COUNTERS),
                wt.DWORD,
            ]
            k32.K32GetProcessMemoryInfo.restype = wt.BOOL
            pmc = PROCESS_MEMORY_COUNTERS()
            pmc.cb = ctypes.sizeof(pmc)
            if k32.K32GetProcessMemoryInfo(k32.GetCurrentProcess(), ctypes.byref(pmc), pmc.cb):
                return float(pmc.PeakWorkingSetSize) / (1024.0 * 1024.0)
        except Exception:
            pass
        return 0.0
    try:
        with open("/proc/self/status", "r") as f:
            for line in f:
                if line.startswith("VmHWM:"):
                    return float(line.split()[1]) / 1024.0
    except Exception:
        pass
    return 0.0

SQL_Q1 = """SELECT l_returnflag, l_linestatus,
    SUM(l_quantity) AS sum_qty,
    SUM(l_extendedprice) AS sum_base_price,
    SUM(l_extendedprice * (1.0 - l_discount)) AS sum_disc_price,
    SUM(l_extendedprice * (1.0 - l_discount) * (1.0 + l_tax)) AS sum_charge,
    AVG(l_quantity) AS avg_qty,
    AVG(l_extendedprice) AS avg_price,
    AVG(l_discount) AS avg_disc,
    COUNT(*) AS count_order
FROM {li}
WHERE l_shipdate <= DATE '1998-09-02'
GROUP BY l_returnflag, l_linestatus
ORDER BY l_returnflag, l_linestatus"""

SQL_Q6 = """SELECT SUM(l_extendedprice * l_discount) AS revenue
FROM {li}
WHERE l_shipdate >= DATE '1994-01-01'
  AND l_shipdate < DATE '1995-01-01'
  AND l_discount >= 0.05
  AND l_discount <= 0.07
  AND l_quantity < 24.0"""

SQL_Q12 = """SELECT l_shipmode,
    SUM(CASE WHEN o_orderpriority = '1-URGENT' OR o_orderpriority = '2-HIGH' THEN 1 ELSE 0 END) AS high_line_count,
    SUM(CASE WHEN o_orderpriority <> '1-URGENT' AND o_orderpriority <> '2-HIGH' THEN 1 ELSE 0 END) AS low_line_count
FROM {ord} JOIN {li} ON o_orderkey = l_orderkey
WHERE l_shipmode IN ('MAIL', 'SHIP')
  AND l_commitdate < l_receiptdate
  AND l_shipdate < l_commitdate
  AND l_receiptdate >= DATE '1994-01-01'
  AND l_receiptdate < DATE '1995-01-01'
GROUP BY l_shipmode
ORDER BY l_shipmode"""

SQL_Q_ADHOC = """SELECT l_returnflag, l_shipmode,
    SUM((l_extendedprice * (1.0 - l_discount) * (1.0 + l_tax) - l_quantity * 12.5) * (1.0 + l_discount * 0.25) + l_quantity * l_tax * 3.0) AS complex_metric,
    AVG(l_extendedprice * (1.0 - l_discount * 0.5) + l_quantity) AS avg_adj,
    COUNT(*) AS cnt
FROM {li}
WHERE l_shipdate >= DATE '1993-01-01'
  AND l_shipdate < DATE '1997-01-01'
  AND l_quantity >= 10.0
  AND l_quantity <= 40.0
  AND l_discount > 0.02
GROUP BY l_returnflag, l_shipmode
ORDER BY l_returnflag, l_shipmode"""

def duckdb_sql(query, mode):
    li_sql = LINEITEM_PARQUET.replace("\\", "/")
    ord_sql = ORDERS_PARQUET.replace("\\", "/")
    li = "lineitem" if mode == "mem" else f"'{li_sql}'"
    ord_t = "orders" if mode == "mem" else f"'{ord_sql}'"
    return {
        "Q1": SQL_Q1,
        "Q6": SQL_Q6,
        "Q12": SQL_Q12,
        "Q_ADHOC": SQL_Q_ADHOC,
    }[query].format(li=li, ord=ord_t)

def run_polars_query(pl, li_src, ord_src, query, streaming):
    if query == "Q1":
        q = (
            li_src.filter(pl.col("l_shipdate") <= datetime.date(1998, 9, 2))
            .group_by(["l_returnflag", "l_linestatus"])
            .agg([
                pl.col("l_quantity").sum().alias("sum_qty"),
                pl.col("l_extendedprice").sum().alias("sum_base_price"),
                (pl.col("l_extendedprice") * (1.0 - pl.col("l_discount"))).sum().alias("sum_disc_price"),
                (pl.col("l_extendedprice") * (1.0 - pl.col("l_discount")) * (1.0 + pl.col("l_tax"))).sum().alias("sum_charge"),
                pl.col("l_quantity").mean().alias("avg_qty"),
                pl.col("l_extendedprice").mean().alias("avg_price"),
                pl.col("l_discount").mean().alias("avg_disc"),
                pl.len().cast(pl.Int64).alias("count_order"),
            ])
            .sort(["l_returnflag", "l_linestatus"])
        )
    elif query == "Q6":
        q = (
            li_src.filter(
                (pl.col("l_shipdate") >= datetime.date(1994, 1, 1))
                & (pl.col("l_shipdate") < datetime.date(1995, 1, 1))
                & (pl.col("l_discount") >= 0.05)
                & (pl.col("l_discount") <= 0.07)
                & (pl.col("l_quantity") < 24.0)
            )
            .select((pl.col("l_extendedprice") * pl.col("l_discount")).sum().alias("revenue"))
        )
    elif query == "Q12":
        li_f = li_src.filter(
            pl.col("l_shipmode").is_in(["MAIL", "SHIP"])
            & (pl.col("l_commitdate") < pl.col("l_receiptdate"))
            & (pl.col("l_shipdate") < pl.col("l_commitdate"))
            & (pl.col("l_receiptdate") >= datetime.date(1994, 1, 1))
            & (pl.col("l_receiptdate") < datetime.date(1995, 1, 1))
        ).select(["l_orderkey", "l_shipmode"])
        ord_f = ord_src.select(["o_orderkey", "o_orderpriority"])
        q = (
            ord_f.join(li_f, left_on="o_orderkey", right_on="l_orderkey", how="inner")
            .group_by("l_shipmode")
            .agg([
                pl.when(pl.col("o_orderpriority").is_in(["1-URGENT", "2-HIGH"]))
                .then(1).otherwise(0).sum().cast(pl.Int64).alias("high_line_count"),
                pl.when(~pl.col("o_orderpriority").is_in(["1-URGENT", "2-HIGH"]))
                .then(1).otherwise(0).sum().cast(pl.Int64).alias("low_line_count"),
            ])
            .sort("l_shipmode")
        )
    elif query == "Q_ADHOC":
        q = (
            li_src.filter(
                (pl.col("l_shipdate") >= datetime.date(1993, 1, 1))
                & (pl.col("l_shipdate") < datetime.date(1997, 1, 1))
                & (pl.col("l_quantity") >= 10.0)
                & (pl.col("l_quantity") <= 40.0)
                & (pl.col("l_discount") > 0.02)
            )
            .group_by(["l_returnflag", "l_shipmode"])
            .agg([
                (
                    (pl.col("l_extendedprice") * (1.0 - pl.col("l_discount")) * (1.0 + pl.col("l_tax")) - pl.col("l_quantity") * 12.5)
                    * (1.0 + pl.col("l_discount") * 0.25)
                    + pl.col("l_quantity") * pl.col("l_tax") * 3.0
                ).sum().alias("complex_metric"),
                (pl.col("l_extendedprice") * (1.0 - pl.col("l_discount") * 0.5) + pl.col("l_quantity")).mean().alias("avg_adj"),
                pl.len().cast(pl.Int64).alias("cnt"),
            ])
            .sort(["l_returnflag", "l_shipmode"])
        )
    else:
        raise ValueError(f"Unknown query {query}")

    if streaming:
        return q.collect(engine="streaming")
    else:
        return q.collect(engine="in-memory")

def main():
    args = sys.argv[1:]
    cmd = "worker"
    engine = "duckdb"
    threads = 2
    mode = "mem"
    query = "Q1"

    i = 0
    while i < len(args):
        if args[i] == "--worker": cmd = "worker"
        elif args[i] == "--cold": cmd = "cold"
        elif args[i] == "--engine": i += 1; engine = args[i]
        elif args[i] == "--threads": i += 1; threads = int(args[i])
        elif args[i] == "--mode": i += 1; mode = args[i]
        elif args[i] == "--query": i += 1; query = args[i]
        i += 1

    if engine.startswith("polars"):
        os.environ["POLARS_MAX_THREADS"] = str(threads)
        import polars as pl
        streaming = (engine == "polars_streaming")
        if mode == "mem":
            li_df = pl.read_parquet(LINEITEM_PARQUET)
            ord_df = pl.read_parquet(ORDERS_PARQUET)
            li_src = li_df.lazy()
            ord_src = ord_df.lazy()
        else:
            li_src = pl.scan_parquet(LINEITEM_PARQUET)
            ord_src = pl.scan_parquet(ORDERS_PARQUET)

        if cmd == "cold":
            t0 = time.perf_counter()
            res = run_polars_query(pl, li_src, ord_src, query, streaming)
            wall_ms = (time.perf_counter() - t0) * 1e3
            print(json.dumps({
                "engine": engine, "query": query, "mode": mode, "threads": threads,
                "cold_wall_ms": wall_ms, "peak_rss_mb": read_vm_hwm_mb(), "num_rows": res.height
            }))
            return

        print(json.dumps({"ready": True, "engine": engine, "threads": threads, "mode": mode, "peak_rss_mb": read_vm_hwm_mb()}), flush=True)
        for line in sys.stdin:
            line = line.strip()
            if not line: continue
            req = json.loads(line)
            qname = req["query"]
            ret_rows = req.get("return_rows", False)
            if mode == "parquet":
                li_src = pl.scan_parquet(LINEITEM_PARQUET)
                ord_src = pl.scan_parquet(ORDERS_PARQUET)
            t0 = time.perf_counter()
            is_stream = (req.get("engine", engine) == "polars_streaming")
            res = run_polars_query(pl, li_src, ord_src, qname, is_stream)
            wall_ms = (time.perf_counter() - t0) * 1e3
            out = {
                "wall_ms": wall_ms, "compile_us": 0.0, "cache_hit": True,
                "peak_rss_mb": read_vm_hwm_mb(), "num_rows": res.height
            }
            if ret_rows:
                out["rows"] = [list(r) for r in res.iter_rows()]
            print(json.dumps(out), flush=True)

    elif engine == "duckdb":
        import duckdb
        con = duckdb.connect(":memory:")
        con.execute(f"SET threads = {threads};")
        if mode == "mem":
            li_sql = LINEITEM_PARQUET.replace("\\", "/")
            ord_sql = ORDERS_PARQUET.replace("\\", "/")
            con.execute(f"CREATE TABLE lineitem AS SELECT * FROM '{li_sql}';")
            con.execute(f"CREATE TABLE orders AS SELECT * FROM '{ord_sql}';")

        if cmd == "cold":
            sql = duckdb_sql(query, mode)
            t0 = time.perf_counter()
            rows = con.execute(sql).fetchall()
            wall_ms = (time.perf_counter() - t0) * 1e3
            print(json.dumps({
                "engine": engine, "query": query, "mode": mode, "threads": threads,
                "cold_wall_ms": wall_ms, "peak_rss_mb": read_vm_hwm_mb(), "num_rows": len(rows)
            }))
            return

        print(json.dumps({"ready": True, "engine": engine, "threads": threads, "mode": mode, "peak_rss_mb": read_vm_hwm_mb()}), flush=True)
        for line in sys.stdin:
            line = line.strip()
            if not line: continue
            req = json.loads(line)
            qname = req["query"]
            ret_rows = req.get("return_rows", False)
            sql = duckdb_sql(qname, mode)
            t0 = time.perf_counter()
            rows = con.execute(sql).fetchall()
            wall_ms = (time.perf_counter() - t0) * 1e3
            out = {
                "wall_ms": wall_ms, "compile_us": 0.0, "cache_hit": True,
                "peak_rss_mb": read_vm_hwm_mb(), "num_rows": len(rows)
            }
            if ret_rows:
                out["rows"] = [list(r) for r in rows]
            print(json.dumps(out), flush=True)

if __name__ == "__main__":
    main()
